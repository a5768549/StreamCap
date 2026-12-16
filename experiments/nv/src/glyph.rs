use std::collections::HashMap;
use std::mem::size_of;

use ab_glyph_rasterizer::{point, Rasterizer};
use anyhow::{anyhow, ensure, Result};
use ttf_parser::{Face, GlyphId, OutlineBuilder, Tag};

const TARGET_WEIGHT: f32 = 100.0;
const MAX_CACHE_ENTRIES: usize = 8192;
const MAX_CACHE_BYTES: usize = 8 * 1024 * 1024;
const MAX_GLYPH_DIM: usize = 512;
const MAX_GLYPH_PIXELS: usize = MAX_GLYPH_DIM * MAX_GLYPH_DIM;
const MAX_OUTLINE_CMDS: usize = 65_536;
const MAX_COORD_ABS: f32 = 1e6;
const CLOSE_EPSILON: f32 = 1e-5;

/// 光柵化後的單一字形資料，left/top 以 baseline 為原點且 y 軸向下。
#[derive(Debug, Clone)]
pub struct Glyph {
    pub advance: f32,
    pub left: i32,
    pub top: i32,
    pub w: usize,
    pub h: usize,
    pub mask: Vec<u8>,
}

impl Glyph {
    fn empty(advance: f32) -> Self {
        Self {
            advance,
            left: 0,
            top: 0,
            w: 0,
            h: 0,
            mask: Vec::new(),
        }
    }
}

struct CacheEntry {
    last_used: u64,
    glyph: Glyph,
}

/// 原生字形光柵化與有界快取管理器。
pub struct Fonts<'a> {
    face: Face<'a>,
    px: f32,
    scale: f32,
    cache: HashMap<char, CacheEntry>,
    cached_bytes: usize,
    max_entries: usize,
    max_bytes: usize,
    tick: u64,
}

impl<'a> Fonts<'a> {
    /// Rasterize the same regular outline used by the local chat_plain renderer.
    pub fn new(data: &'a [u8], px: f32) -> Result<Self> {
        ensure!(px.is_finite() && px > 0.0, "無效的字體大小 px: {px}");
        ensure!(px <= MAX_GLYPH_DIM as f32, "字體大小 px 超出上限: {px}");

        let mut face = Face::parse(data, 0).map_err(|e| anyhow!("字體解析失敗: {e}"))?;
        let upem = face.units_per_em();
        ensure!(upem > 0, "無效的字體 units_per_em");

        // Match the local DirectWrite/libass thin face; horizontal overdraw supplies weight.
        let _ = face.set_variation(Tag::from_bytes(b"wght"), TARGET_WEIGHT);

        Ok(Self {
            face,
            px,
            scale: px / f32::from(upem),
            cache: HashMap::new(),
            cached_bytes: 0,
            max_entries: MAX_CACHE_ENTRIES,
            max_bytes: MAX_CACHE_BYTES,
            tick: 0,
        })
    }

    pub fn supports(&self, c: char) -> bool {
        self.face.glyph_index(c).is_some_and(|id| id.0 != 0)
    }
    /// 取得並快取字元光柵化結果。
    pub fn glyph(&mut self, c: char) -> Result<&Glyph> {
        let hit = if let Some(entry) = self.cache.get_mut(&c) {
            self.tick = self.tick.wrapping_add(1);
            entry.last_used = self.tick;
            true
        } else {
            false
        };

        if !hit {
            let glyph = self.rasterize_char(c)?;
            let bytes = Self::entry_bytes(&glyph);
            self.evict_if_needed(bytes);
            self.tick = self.tick.wrapping_add(1);
            self.cached_bytes = self.cached_bytes.saturating_add(bytes);
            self.cache.insert(
                c,
                CacheEntry {
                    last_used: self.tick,
                    glyph,
                },
            );
        }

        self.cache
            .get(&c)
            .map(|entry| &entry.glyph)
            .ok_or_else(|| anyhow!("字形快取查詢失敗"))
    }

    fn entry_bytes(glyph: &Glyph) -> usize {
        size_of::<char>() + size_of::<CacheEntry>() + glyph.mask.capacity()
    }

    fn evict_if_needed(&mut self, incoming_bytes: usize) {
        if self.cache.len() < self.max_entries
            && self.cached_bytes.saturating_add(incoming_bytes) <= self.max_bytes
        {
            return;
        }

        let target_entries = (self.max_entries * 3 / 4).min(self.max_entries.saturating_sub(1));
        let target_bytes =
            (self.max_bytes * 3 / 4).min(self.max_bytes.saturating_sub(incoming_bytes));

        let mut order: Vec<(u64, char)> = self
            .cache
            .iter()
            .map(|(&ch, entry)| (entry.last_used, ch))
            .collect();
        order.sort_unstable_by_key(|&(tick, _)| tick);

        for (_, ch) in order {
            if self.cache.len() <= target_entries && self.cached_bytes <= target_bytes {
                break;
            }
            if let Some(removed) = self.cache.remove(&ch) {
                self.cached_bytes = self
                    .cached_bytes
                    .saturating_sub(Self::entry_bytes(&removed.glyph));
            }
        }
    }

    fn rasterize_char(&self, c: char) -> Result<Glyph> {
        if c.is_whitespace() {
            return Ok(Glyph::empty(self.space_advance(c)));
        }
        if c.is_control() {
            return Ok(Glyph::empty(0.0));
        }

        if let Some(gid) = self.face.glyph_index(c).filter(|id| id.0 != 0) {
            return self.rasterize_gid(gid);
        }

        // 不支援的字元優先使用 U+FFFD 替代符號，否則繪製清楚的空心方框。
        if let Some(rep_gid) = self.face.glyph_index('\u{FFFD}').filter(|id| id.0 != 0) {
            let rep = self.rasterize_gid(rep_gid)?;
            if rep.w > 0 && rep.h > 0 {
                return Ok(rep);
            }
        }

        Ok(Self::fallback_box(self.px))
    }

    fn space_advance(&self, c: char) -> f32 {
        let gid = self
            .face
            .glyph_index(c)
            .filter(|id| id.0 != 0)
            .or_else(|| self.face.glyph_index(' ').filter(|id| id.0 != 0));
        match gid.and_then(|id| self.face.glyph_hor_advance(id)) {
            Some(adv) => f32::from(adv) * self.scale,
            None => self.px * 0.5,
        }
    }

    fn rasterize_gid(&self, gid: GlyphId) -> Result<Glyph> {
        let advance = self
            .face
            .glyph_hor_advance(gid)
            .map_or(0.0, |v| f32::from(v) * self.scale);

        let mut collector = OutlineCollector::new(self.scale);
        let _ = self.face.outline_glyph(gid, &mut collector);
        collector.rasterize(advance)
    }

    fn fallback_box(px: f32) -> Glyph {
        let w = (px * 0.6).round().clamp(4.0, MAX_GLYPH_DIM as f32) as usize;
        let h = (px * 0.8).round().clamp(5.0, MAX_GLYPH_DIM as f32) as usize;
        let stroke = ((px / 12.0).round() as usize).clamp(1, (w.min(h) / 3).max(1));
        let left = (px * 0.1).round().max(1.0) as i32;
        let top = -(h as i32);
        let advance = w as f32 + (left as f32) * 2.0;

        let mut mask = vec![0u8; w * h];
        for (y, row) in mask.chunks_exact_mut(w).enumerate() {
            let y_edge = y < stroke || y >= h - stroke;
            for (x, pixel) in row.iter_mut().enumerate() {
                if y_edge || x < stroke || x >= w - stroke {
                    *pixel = 255;
                }
            }
        }

        Glyph {
            advance,
            left,
            top,
            w,
            h,
            mask,
        }
    }
}

#[derive(Clone, Copy)]
enum OutlineCmd {
    Line([f32; 2], [f32; 2]),
    Quad([f32; 2], [f32; 2], [f32; 2]),
    Cubic([f32; 2], [f32; 2], [f32; 2], [f32; 2]),
}

struct OutlineCollector {
    scale: f32,
    cmds: Vec<OutlineCmd>,
    start: Option<[f32; 2]>,
    cur: [f32; 2],
    min_x: f32,
    min_y: f32,
    max_x: f32,
    max_y: f32,
    has_point: bool,
    too_complex: bool,
}

impl OutlineCollector {
    fn new(scale: f32) -> Self {
        Self {
            scale,
            cmds: Vec::new(),
            start: None,
            cur: [0.0, 0.0],
            min_x: f32::INFINITY,
            min_y: f32::INFINITY,
            max_x: f32::NEG_INFINITY,
            max_y: f32::NEG_INFINITY,
            has_point: false,
            too_complex: false,
        }
    }

    fn map_pt(&self, x: f32, y: f32) -> [f32; 2] {
        // 字體座標 y 軸向上，轉換為 baseline 原點、y 軸向下的像素座標。
        [x * self.scale, -y * self.scale]
    }

    fn include_pt(&mut self, p: [f32; 2]) {
        if !p[0].is_finite() || !p[1].is_finite() {
            return;
        }
        self.min_x = self.min_x.min(p[0]);
        self.min_y = self.min_y.min(p[1]);
        self.max_x = self.max_x.max(p[0]);
        self.max_y = self.max_y.max(p[1]);
        self.has_point = true;
    }

    fn push_cmd(&mut self, cmd: OutlineCmd) {
        if self.cmds.len() >= MAX_OUTLINE_CMDS {
            self.too_complex = true;
            return;
        }
        self.cmds.push(cmd);
    }

    fn rasterize(&mut self, advance: f32) -> Result<Glyph> {
        if self.start.is_some() {
            self.close();
        }
        ensure!(!self.too_complex, "字形輪廓段數超出上限");

        if !self.has_point || self.cmds.is_empty() {
            return Ok(Glyph::empty(advance));
        }

        let left_f = self.min_x.floor();
        let top_f = self.min_y.floor();
        let right_f = self.max_x.ceil();
        let bottom_f = self.max_y.ceil();

        ensure!(
            left_f.is_finite()
                && top_f.is_finite()
                && right_f.is_finite()
                && bottom_f.is_finite()
                && left_f.abs() <= MAX_COORD_ABS
                && top_f.abs() <= MAX_COORD_ABS,
            "字形邊界座標無效"
        );

        let wf = right_f - left_f;
        let hf = bottom_f - top_f;
        if wf <= 0.0 || hf <= 0.0 {
            return Ok(Glyph::empty(advance));
        }

        ensure!(
            wf <= MAX_GLYPH_DIM as f32 && hf <= MAX_GLYPH_DIM as f32,
            "字形尺寸超出上限: {wf}x{hf}"
        );
        let w = wf as usize;
        let h = hf as usize;
        ensure!(
            w.saturating_mul(h) <= MAX_GLYPH_PIXELS,
            "字形像素數超出上限: {w}x{h}"
        );

        let left = left_f as i32;
        let top = top_f as i32;
        let ox = left as f32;
        let oy = top as f32;

        let mut rast = Rasterizer::new(w, h);
        for cmd in &self.cmds {
            match *cmd {
                OutlineCmd::Line(p0, p1) => {
                    rast.draw_line(point(p0[0] - ox, p0[1] - oy), point(p1[0] - ox, p1[1] - oy));
                }
                OutlineCmd::Quad(p0, p1, p2) => {
                    rast.draw_quad(
                        point(p0[0] - ox, p0[1] - oy),
                        point(p1[0] - ox, p1[1] - oy),
                        point(p2[0] - ox, p2[1] - oy),
                    );
                }
                OutlineCmd::Cubic(p0, p1, p2, p3) => {
                    rast.draw_cubic(
                        point(p0[0] - ox, p0[1] - oy),
                        point(p1[0] - ox, p1[1] - oy),
                        point(p2[0] - ox, p2[1] - oy),
                        point(p3[0] - ox, p3[1] - oy),
                    );
                }
            }
        }

        let mut mask = vec![0u8; w * h];
        rast.for_each_pixel(|idx, alpha| {
            if let Some(slot) = mask.get_mut(idx) {
                *slot = (alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
            }
        });

        Ok(Glyph {
            advance,
            left,
            top,
            w,
            h,
            mask,
        })
    }
}

impl OutlineBuilder for OutlineCollector {
    fn move_to(&mut self, x: f32, y: f32) {
        if self.start.is_some() {
            self.close();
        }
        let p = self.map_pt(x, y);
        self.start = Some(p);
        self.cur = p;
    }

    fn line_to(&mut self, x: f32, y: f32) {
        let p0 = self.cur;
        let p1 = self.map_pt(x, y);
        self.include_pt(p0);
        self.include_pt(p1);
        self.push_cmd(OutlineCmd::Line(p0, p1));
        self.cur = p1;
    }

    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        let p0 = self.cur;
        let p1 = self.map_pt(x1, y1);
        let p2 = self.map_pt(x, y);
        self.include_pt(p0);
        self.include_pt(p1);
        self.include_pt(p2);
        self.push_cmd(OutlineCmd::Quad(p0, p1, p2));
        self.cur = p2;
    }

    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        let p0 = self.cur;
        let p1 = self.map_pt(x1, y1);
        let p2 = self.map_pt(x2, y2);
        let p3 = self.map_pt(x, y);
        self.include_pt(p0);
        self.include_pt(p1);
        self.include_pt(p2);
        self.include_pt(p3);
        self.push_cmd(OutlineCmd::Cubic(p0, p1, p2, p3));
        self.cur = p3;
    }

    fn close(&mut self) {
        if let Some(start) = self.start.take() {
            let p0 = self.cur;
            if (p0[0] - start[0]).abs() > CLOSE_EPSILON || (p0[1] - start[1]).abs() > CLOSE_EPSILON
            {
                self.include_pt(p0);
                self.include_pt(start);
                self.push_cmd(OutlineCmd::Line(p0, start));
            }
            self.cur = start;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 建立極簡有效的 TrueType 字體（含 ' ' 與 'A' 矩形輪廓），不依賴外部檔案與 GDI。
    fn build_test_ttf() -> Vec<u8> {
        let mut cmap = Vec::new();
        cmap.extend_from_slice(&0u16.to_be_bytes());
        cmap.extend_from_slice(&1u16.to_be_bytes());
        cmap.extend_from_slice(&3u16.to_be_bytes());
        cmap.extend_from_slice(&1u16.to_be_bytes());
        cmap.extend_from_slice(&12u32.to_be_bytes());

        cmap.extend_from_slice(&4u16.to_be_bytes());
        cmap.extend_from_slice(&40u16.to_be_bytes());
        cmap.extend_from_slice(&0u16.to_be_bytes());
        cmap.extend_from_slice(&6u16.to_be_bytes());
        cmap.extend_from_slice(&4u16.to_be_bytes());
        cmap.extend_from_slice(&1u16.to_be_bytes());
        cmap.extend_from_slice(&2u16.to_be_bytes());
        for v in [0x0020u16, 0x0041, 0xFFFF] {
            cmap.extend_from_slice(&v.to_be_bytes());
        }
        cmap.extend_from_slice(&0u16.to_be_bytes());
        for v in [0x0020u16, 0x0041, 0xFFFF] {
            cmap.extend_from_slice(&v.to_be_bytes());
        }
        for v in [-31i16, -63, 1] {
            cmap.extend_from_slice(&v.to_be_bytes());
        }
        for v in [0u16, 0, 0] {
            cmap.extend_from_slice(&v.to_be_bytes());
        }

        let mut glyf = Vec::new();
        for v in [1i16, 100, 0, 600, 700] {
            glyf.extend_from_slice(&v.to_be_bytes());
        }
        glyf.extend_from_slice(&3u16.to_be_bytes());
        glyf.extend_from_slice(&0u16.to_be_bytes());
        glyf.extend_from_slice(&[0x01, 0x01, 0x01, 0x01]);
        for dx in [100i16, 500, 0, -500] {
            glyf.extend_from_slice(&dx.to_be_bytes());
        }
        for dy in [0i16, 0, 700, 0] {
            glyf.extend_from_slice(&dy.to_be_bytes());
        }

        let mut head = vec![0u8; 54];
        head[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
        head[4..8].copy_from_slice(&0x0001_0000u32.to_be_bytes());
        head[12..16].copy_from_slice(&0x5F0F_3CF5u32.to_be_bytes());
        head[18..20].copy_from_slice(&1000u16.to_be_bytes());
        head[38..40].copy_from_slice(&(-200i16).to_be_bytes());
        head[40..42].copy_from_slice(&800i16.to_be_bytes());
        head[42..44].copy_from_slice(&800i16.to_be_bytes());
        head[46..48].copy_from_slice(&8u16.to_be_bytes());
        head[48..50].copy_from_slice(&2i16.to_be_bytes());
        head[50..52].copy_from_slice(&1i16.to_be_bytes());

        let mut hhea = vec![0u8; 36];
        hhea[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
        hhea[4..6].copy_from_slice(&800i16.to_be_bytes());
        hhea[6..8].copy_from_slice(&(-200i16).to_be_bytes());
        hhea[10..12].copy_from_slice(&700u16.to_be_bytes());
        hhea[34..36].copy_from_slice(&3u16.to_be_bytes());

        let mut hmtx = Vec::new();
        for (adv, lsb) in [(600u16, 0i16), (300, 0), (700, 100)] {
            hmtx.extend_from_slice(&adv.to_be_bytes());
            hmtx.extend_from_slice(&lsb.to_be_bytes());
        }

        let mut loca = Vec::new();
        for off in [0u32, 0, 0, glyf.len() as u32] {
            loca.extend_from_slice(&off.to_be_bytes());
        }

        let mut maxp = vec![0u8; 32];
        maxp[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
        maxp[4..6].copy_from_slice(&3u16.to_be_bytes());
        maxp[6..8].copy_from_slice(&4u16.to_be_bytes());
        maxp[8..10].copy_from_slice(&1u16.to_be_bytes());

        let tables: [([u8; 4], Vec<u8>); 7] = [
            (*b"cmap", cmap),
            (*b"glyf", glyf),
            (*b"head", head),
            (*b"hhea", hhea),
            (*b"hmtx", hmtx),
            (*b"loca", loca),
            (*b"maxp", maxp),
        ];

        let num_tables = tables.len() as u16;
        let mut out = Vec::new();
        out.extend_from_slice(&0x0001_0000u32.to_be_bytes());
        out.extend_from_slice(&num_tables.to_be_bytes());
        out.extend_from_slice(&64u16.to_be_bytes());
        out.extend_from_slice(&2u16.to_be_bytes());
        out.extend_from_slice(&48u16.to_be_bytes());

        let mut offset = 12u32 + u32::from(num_tables) * 16;
        for (tag, data) in &tables {
            let len = data.len() as u32;
            out.extend_from_slice(tag);
            out.extend_from_slice(&0u32.to_be_bytes());
            out.extend_from_slice(&offset.to_be_bytes());
            out.extend_from_slice(&len.to_be_bytes());
            offset += (len + 3) & !3;
        }
        for (_, data) in &tables {
            out.extend_from_slice(data);
            let pad = (4 - (data.len() % 4)) % 4;
            out.resize(out.len() + pad, 0);
        }
        out
    }

    #[test]
    fn render_glyph_space_and_fallback() {
        let ttf = build_test_ttf();
        let mut fonts = Fonts::new(&ttf, 25.0).expect("字體建立應成功");

        let g = fonts.glyph('A').expect("應能光柵化 A");
        assert!((g.advance - 17.5).abs() < 1e-3);
        assert_eq!(g.left, 2);
        assert_eq!(g.top, -18);
        assert_eq!(g.w, 13);
        assert_eq!(g.h, 18);
        assert_eq!(g.mask.len(), g.w * g.h);
        assert_eq!(g.mask[(g.h / 2) * g.w + (g.w / 2)], 255);

        let sp = fonts.glyph(' ').expect("空白應成功回傳");
        assert!((sp.advance - 7.5).abs() < 1e-3);
        assert_eq!(sp.w, 0);
        assert_eq!(sp.h, 0);
        assert!(sp.mask.is_empty());

        let missing = fonts.glyph('漢').expect("缺字應回退至方框");
        assert!(missing.w >= 4 && missing.h >= 5);
        assert!(missing.top < 0);
        assert_eq!(missing.mask[0], 255);
        assert_eq!(
            missing.mask[(missing.h / 2) * missing.w + (missing.w / 2)],
            0
        );
    }

    #[test]
    fn outline_builder_supports_line_quad_cubic_close() {
        let mut builder = OutlineCollector::new(0.025);
        builder.move_to(0.0, 0.0);
        builder.line_to(400.0, 0.0);
        builder.quad_to(600.0, 200.0, 400.0, 400.0);
        builder.curve_to(250.0, 600.0, 100.0, 600.0, 0.0, 400.0);
        builder.close();

        let glyph = builder.rasterize(15.0).expect("曲線輪廓光柵化應成功");
        assert!(glyph.w > 0 && glyph.h > 0);
        assert!(glyph.top < 0);
        assert!(glyph.mask.iter().any(|&a| a > 200));
    }

    #[test]
    fn cache_evicts_within_limit_and_rejects_bad_input() {
        let ttf = build_test_ttf();
        assert!(Fonts::new(&ttf, 0.0).is_err());
        assert!(Fonts::new(&ttf, f32::NAN).is_err());
        assert!(Fonts::new(b"invalid", 25.0).is_err());

        let mut fonts = Fonts::new(&ttf, 25.0).expect("字體建立應成功");
        fonts.max_entries = 2;
        fonts.max_bytes = 1024;

        for ch in ['A', ' ', '漢', '字'] {
            let _ = fonts.glyph(ch).expect("查詢應成功");
            assert!(fonts.cache.len() <= 2);
            assert!(fonts.cached_bytes <= 1024);
        }
    }
}
