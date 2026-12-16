//! SCR2 motion data; timeline positions always refer to global output frames.
use crate::{
    glyph::Fonts,
    paint::over,
    rich::{num, Line, Sprite},
};
use anyhow::{ensure, Context, Result};
use std::{io::Read, sync::Arc};
struct Clip {
    frames: Vec<(u32, Vec<u8>)>,
    width: usize,
}
struct Gift {
    enter: u32,
    at: u32,
    user: String,
    label: String,
    count: u32,
    icon: Option<Arc<Sprite>>,
}
pub struct Effects {
    clips: Vec<Clip>,
    links: Vec<Option<usize>>,
    gifts: Vec<Gift>,
}
fn string(r: &mut impl Read, n: usize) -> Result<String> {
    ensure!(n <= 144, "gift label too long");
    let mut b = vec![0; n];
    r.read_exact(&mut b)?;
    Ok(String::from_utf8(b)?)
}
pub fn read(r: &mut impl Read, lines: &[Line]) -> Result<Effects> {
    let count = num(r)?;
    ensure!(count <= 1024, "too many clips");
    let mut clips = Vec::new();
    let mut budget = 0;
    for _ in 0..count {
        let width = num(r)?;
        let size = num(r)?;
        ensure!(
            (1..=256).contains(&width) && (2..=120).contains(&size),
            "bad clip dimensions"
        );
        let bytes = width * 48 * 4;
        budget += bytes * size;
        ensure!(budget <= 48 * 1024 * 1024, "sticker budget");
        let mut frames = Vec::new();
        let mut prior = 0;
        for _ in 0..size {
            let ms = num(r)? as u32;
            ensure!(ms > prior && ms <= 14000, "bad clip timing");
            prior = ms;
            let mut data = vec![0; bytes];
            r.read_exact(&mut data)?;
            frames.push((ms, data));
        }
        clips.push(Clip { frames, width });
    }
    let n = num(r)?;
    ensure!(n <= lines.len(), "invalid clip links");
    let mut links = vec![None; lines.len()];
    for _ in 0..n {
        let row = num(r)?;
        let id = num(r)?;
        ensure!(
            row < lines.len()
                && id < clips.len()
                && links[row].is_none()
                && lines[row]
                    .images
                    .iter()
                    .any(|i| i.image.h == 48 && i.image.w == clips[id].width),
            "invalid clip link"
        );
        links[row] = Some(id);
    }
    let mut icons = vec![None];
    let mut total = 0;
    loop {
        let w = num(r)?;
        if w == 0 {
            break;
        }
        ensure!(w <= 256 && icons.len() <= 1024, "invalid gift sprite");
        total += w * 48 * 4;
        ensure!(total <= 9 * 1024 * 1024, "gift icon budget");
        let mut rgba = vec![0; w * 48 * 4];
        r.read_exact(&mut rgba)?;
        icons.push(Some(Arc::new(Sprite { w, h: 48, rgba })));
    }
    let n = num(r)?;
    ensure!(n <= 50000, "gift count");
    let mut gifts: Vec<Gift> = Vec::new();
    let mut prior = 0;
    for _ in 0..n {
        let at = num(r)? as u32;
        let count = num(r)? as u32;
        let icon = icons.get(num(r)?).context("bad gift icon")?.clone();
        let a = num(r)?;
        let b = num(r)?;
        let user = string(r, a)?;
        let label = string(r, b)?;
        ensure!(at >= prior && !label.is_empty(), "gift order");
        prior = at;
        let enter = if count > 1 && !user.is_empty() {
            gifts
                .iter()
                .rev()
                .take(3)
                .find(|g| at - g.at < LIFE && g.user == user && g.label == label && g.count < count)
                .map_or(at, |g| g.enter)
        } else {
            at
        };
        gifts.push(Gift {
            enter,
            at,
            count,
            icon,
            user,
            label,
        });
    }
    Ok(Effects {
        clips,
        links,
        gifts,
    })
}
const LIFE: u32 = 84;
impl Clip {
    fn index(&self, age: u32) -> usize {
        let ms = age.min(119) * 1000 / 30 % self.frames.last().unwrap().0;
        self.frames.partition_point(|(end, _)| *end <= ms)
    }
}
impl Effects {
    fn clip(&self, row: usize) -> Option<&Clip> {
        self.links[row].map(|id| &self.clips[id])
    }
    pub fn pixels<'a>(&'a self, row: usize, age: u32, sprite: &'a Sprite) -> (&'a [u8], usize) {
        if sprite.h == 48 {
            if let Some(c) = self.clip(row) {
                return (&c.frames[c.index(age)].1, 0);
            }
        }
        let rise = if sprite.h != 32 && age < 18 {
            ((std::f32::consts::PI * age as f32 / 18.).sin() * 6.).round() as usize
        } else {
            0
        };
        (&sprite.rgba, rise)
    }
    pub fn dirty(&self, frame: u32, rows: &[Line], end: usize) -> bool {
        for (i, row) in rows
            .iter()
            .enumerate()
            .take(end)
            .skip(end.saturating_sub(6))
        {
            let age = frame - row.at;
            if age == 0 {
                return true;
            }
            if let Some(c) = self.clip(i) {
                if age < 120 && c.index(age) != c.index(age - 1) {
                    return true;
                }
            } else if age <= 18 && row.images.iter().any(|p| p.image.h != 32) {
                return true;
            }
        }
        let last = self.gifts.partition_point(|g| g.at <= frame);
        self.gifts[..last].iter().rev().take(3).any(|g| {
            let age = frame - g.at;
            age <= LIFE && (!(17..69).contains(&age) || age.is_multiple_of(3))
        })
    }
    fn active(&self, frame: u32) -> Vec<&Gift> {
        let end = self.gifts.partition_point(|g| g.at <= frame);
        let mut items: Vec<&Gift> = Vec::new();
        for g in self.gifts[..end].iter().rev().take(3) {
            if frame - g.at >= LIFE {
                break;
            }
            if !g.user.is_empty()
                && items
                    .iter()
                    .any(|new| new.user == g.user && new.label == g.label && new.count > g.count)
            {
                continue;
            }
            items.push(g);
            if items.len() == 2 {
                break;
            }
        }
        items
    }
    pub fn reserve(&self, frame: u32, bottom: usize) -> usize {
        let n = self.active(frame).len();
        bottom.saturating_sub(if n == 0 { 4 } else { n * 86 + 22 })
    }
    pub fn draw(
        &self,
        frame: u32,
        pixels: &mut [[u8; 4]],
        width: usize,
        bottom: usize,
        fonts: &mut Fonts<'_>,
    ) -> Result<()> {
        for (i, g) in self.active(frame).into_iter().enumerate() {
            let Some(y) = bottom.checked_sub((i + 1) * 86) else {
                continue;
            };
            let age = frame - g.at;
            let entry = frame - g.enter;
            let fade = ((entry + 1) as f32 / 9.)
                .min((LIFE - age) as f32 / 14.)
                .clamp(0., 1.);
            let slide = (1. - (entry as f32 / 12.).min(1.)).powi(3);
            let x = 40 - (slide * 38.) as usize;
            let w = width.saturating_sub(68).min(492);
            let mut canvas = Canvas {
                pixels,
                width,
                fade,
            };
            let gold = g.count >= 5;
            for j in 0..72 {
                for k in 0..w {
                    let dx = 20usize.saturating_sub(k.min(w - 1 - k));
                    let dy = 20usize.saturating_sub(j.min(71 - j));
                    if dx * dx + dy * dy > 400 {
                        continue;
                    }
                    let v = (k * 105 / w) as u8;
                    let bg = if gold {
                        [95 + v, 35 + v / 2, 44]
                    } else {
                        [41 + v, 23 + v / 4, 91 + v / 2]
                    };
                    let border =
                        dx * dx + dy * dy > 355 || j == 0 || j == 71 || k == 0 || k == w - 1;
                    canvas.dot(
                        x + k,
                        y + j,
                        if border { [255, 210, 135] } else { bg },
                        if border { 224 } else { 232 },
                    );
                }
            }
            let bob = ((age as f32 * 0.35).sin() * 3. + 3.) as usize;
            if let Some(icon) = &g.icon {
                let scale = 48. / icon.w.max(icon.h) as f32;
                let sw = (icon.w as f32 * scale).round().max(1.) as usize;
                let sh = (48. * scale).round().max(1.) as usize;
                for v in 0..sh {
                    for u in 0..sw {
                        let a = ((v * 48 / sh) * icon.w + u * icon.w / sw) * 4;
                        let c = &icon.rgba[a..a + 4];
                        canvas.dot(
                            x + 38 + u - sw / 2,
                            y + 39 + v - sh / 2 - bob,
                            [c[0], c[1], c[2]],
                            c[3],
                        );
                    }
                }
            } else {
                canvas.present(x + 15, y + 17 - bob);
            }
            let count = if g.count == 0 {
                String::new()
            } else {
                format!("×{}", g.count)
            };
            let count_width = if count.is_empty() {
                0
            } else {
                count.chars().count() * 16 + 16
            };
            let right = x + w - 10;
            let limit = right.saturating_sub(count_width);
            let title = if g.user.is_empty() {
                "收到禮物".to_owned()
            } else {
                format!("{}  送出", g.user)
            };
            canvas.text(fonts, &title, x + 76, y + 29, limit, [255, 220, 162])?;
            canvas.text(fonts, &g.label, x + 76, y + 59, limit, [255, 255, 255])?;
            if !count.is_empty() {
                let pop = if age < 12 {
                    (age as f32 * std::f32::consts::PI / 12.).sin() * 7.
                } else {
                    0.
                };
                canvas.text(
                    fonts,
                    &count,
                    limit + 3,
                    y + 47 - pop as usize,
                    right,
                    [255, 233, 126],
                )?;
            }
            for k in 0..6 {
                let phase = (age as usize + k * 11) % 36;
                let cx = x + (k * 61 + 15) % w;
                let cy = y.saturating_sub(phase / 2);
                let radius = (3 - (phase / 12)).max(1);
                for j in 0..radius * 2 + 1 {
                    canvas.dot((cx + j).saturating_sub(radius), cy, [255, 224, 133], 220);
                    canvas.dot(cx, cy.saturating_sub(radius) + j, [255, 238, 159], 220);
                }
            }
        }
        Ok(())
    }
}
struct Canvas<'a> {
    pixels: &'a mut [[u8; 4]],
    width: usize,
    fade: f32,
}
impl Canvas<'_> {
    fn dot(&mut self, x: usize, y: usize, c: [u8; 3], a: u8) {
        if x < self.width {
            if let Some(p) = self.pixels.get_mut(y * self.width + x) {
                over(p, c, (a as f32 * self.fade).round() as u8);
            }
        }
    }
    fn present(&mut self, x: usize, y: usize) {
        for v in 0..45 {
            for u in 0..46 {
                let ribbon = (20..26).contains(&u);
                let lid = (10..19).contains(&v);
                let sides = (3..43).contains(&u) && v >= 19;
                let loop_x = (u as i32 - 23).abs() - 8;
                let loop_y = v as i32 - 6;
                let d = loop_x * loop_x + loop_y * loop_y;
                let color = if (14..=36).contains(&d) && v < 12 || ribbon && (sides || lid) {
                    [255, 222, 106]
                } else if lid {
                    [255, 113, 134]
                } else if sides {
                    [245, 55, 103]
                } else {
                    continue;
                };
                self.dot(x + u, y + v, color, 255);
            }
        }
    }
    fn text(
        &mut self,
        fonts: &mut Fonts<'_>,
        s: &str,
        x: usize,
        y: usize,
        right: usize,
        c: [u8; 3],
    ) -> Result<()> {
        let mut pen = x as f32;
        for ch in s.chars() {
            let g = fonts.glyph(ch)?;
            if pen + g.advance > right as f32 {
                break;
            }
            for (v, row) in g.mask.chunks(g.w.max(1)).enumerate() {
                for (u, &a) in row.iter().enumerate() {
                    if a > 0 {
                        let px = pen.round() as i32 + g.left + u as i32;
                        let py = y as i32 + g.top + v as i32;
                        if px >= 0 && py >= 0 && px < right as i32 {
                            let a = a.saturating_mul(2);
                            self.dot(px as usize, py as usize, c, a);
                            self.dot(px as usize + 1, py as usize, c, a);
                        }
                    }
                }
            }
            pen += g.advance;
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn variable_delays_and_hold() {
        let c = Clip {
            width: 1,
            frames: vec![(100, vec![]), (300, vec![])],
        };
        assert_eq!(
            [0, 2, 3, 8, 9, 12, 120, 121].map(|n| c.index(n)),
            [0, 0, 1, 1, 0, 1, 0, 0]
        );
    }
    #[test]
    fn combo_replaces_and_expires() {
        let make = |at, count| Gift {
            enter: at,
            at,
            user: "A".into(),
            label: "flower".into(),
            count,
            icon: None,
        };
        let e = Effects {
            links: vec![],
            clips: vec![],
            gifts: vec![make(30, 1), make(45, 3)],
        };
        assert!(e.active(29).is_empty());
        assert_eq!(e.active(46).len(), 1);
        assert_eq!(e.active(46)[0].count, 3);
        assert!(e.active(129).is_empty());
        assert!(e.dirty(129, &[], 0));
    }
}
