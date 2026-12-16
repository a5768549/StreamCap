use std::fmt::Write;

const MAX_SETPTS_LEN: usize = 16_384;
const MAX_TREE_DEPTH: usize = 16;

pub(super) fn enabled(req: &super::Request, source: super::Source) -> bool {
    req.mode == "chat_plain"
        && (source.yuv420p || source.jpeg420)
        && source.width.is_multiple_of(2)
        && source.height.is_multiple_of(2)
        && source.width.max(source.height) <= 1920
        && source.width.min(source.height) <= 1080
        && matches!(source.fps, 25 | 30)
        && std::env::var("STREAMCAP_PLAIN_CACHE").as_deref() != Ok("0")
}

pub(super) fn prepare(
    ass: &std::path::Path,
    source: super::Source,
    seconds: f64,
) -> Option<String> {
    // Bound memory and CPU on huge chats, and avoid constructing plates for empty segments.
    if std::fs::metadata(ass).ok()?.len() > 4 * 1024 * 1024 {
        return None;
    }
    let text = std::fs::read_to_string(ass).ok()?;
    if !text.lines().any(|l| l.starts_with("Dialogue:")) {
        return None;
    }
    cached_graph(
        &text,
        source.width,
        source.height,
        source.fps,
        (seconds * source.fps as f64).round() as u32,
    )
}

/// 依靜態 ASS 字幕事件產生稀疏快取排程的 FFmpeg `filter_complex` 字串。
/// 若輸入無效、偵測到動畫語法，或 `setpts` 表達式超出安全上限，回退為 `None`。
pub fn cached_graph(src: &str, width: u32, height: u32, fps: u32, frames: u32) -> Option<String> {
    if width == 0 || height == 0 || fps == 0 || frames == 0 {
        return None;
    }

    let keyframes = collect_keyframes(src, fps, frames)?;
    let mut expr = String::new();
    if !build_setpts_tree(&keyframes, 0, 0, &mut expr, MAX_SETPTS_LEN) {
        return None;
    }

    let setpts = if expr.contains(',') {
        format!("'{expr}'")
    } else {
        expr
    };
    let n = keyframes.len();
    // Keep libass at its original PlayRes, then crop away the unused top of
    // the frame before the per-frame overlay. Only reduce bounds on generated
    // absolute, top-left-aligned lines. Always round down to a chroma boundary.
    let top = src
        .lines()
        .filter_map(|l| l.strip_prefix("Dialogue:"))
        .map(|line| {
            line.splitn(10, ',')
                .nth(9)?
                .strip_prefix(r"{\an7\pos(")?
                .split_once(',')?
                .1
                .split_once(')')?
                .0
                .parse::<u32>()
                .ok()
        })
        .collect::<Option<Vec<_>>>()?
        .into_iter()
        .min()
        .unwrap_or(0);
    if top >= height || !height.is_multiple_of(2) || !width.is_multiple_of(2) {
        return None;
    }
    let y = top.saturating_sub(64) & !1;
    let band = height - y;
    // ass:alpha=1 does not produce source-over coverage. Paint the original
    // ASS twice per update, on *literal* luma 0 and 255 (not range-dependent
    // black/white). Their difference is inverse coverage for either TV or PC.
    // FFmpeg premultiplied 8-bit YUV overlay subtracts 16 from the foreground
    // except when opaque. Chroma already pivots around neutral 128.
    let plate = |color: &str, level: u8| {
        format!("color=c={color}:s={width}x{height}:r={fps},format=yuv420p,trim=end_frame={n},setpts={setpts},lut=y={level},ass=captions.ass,crop={width}:{band}:0:{y},split")
    };
    let black = plate("black", 0);
    let white = plate("white", 255);
    Some(format!(
        "[0:v:0]fps={fps}:start_time=0:eof_action=pass[base];\
         {black}[lo][x];{white}[hi][y];\
         [lo][hi]lut2=c0='clip(255-y+x,0,255)',extractplanes=y[mask];\
         [x][y]lut2=c0='min(255,x+16)':c1=x:c2=x[fg];\
         [fg][mask]alphamerge[layer];\
         [base][layer]overlay=x=0:y={y}:alpha=premultiplied:repeatlast=1:eof_action=repeat:format=yuv420[vout]"
    ))
}

/// 模擬 FFmpeg `vf_subtitles` 傳給 `ass_render_frame` 的整數毫秒時間。
#[inline]
fn ffmpeg_ass_time_ms(frame: u32, fps: u32) -> u64 {
    ((frame as f64) * (1.0_f64 / (fps as f64)) * 1000.0_f64) as u64
}

/// 尋找首個滿足 `ffmpeg_ass_time_ms(frame, fps) >= target_ms` 的影格索引（若皆小於則回傳 `frames`）。
fn first_frame_ge_ms(target_ms: u64, fps: u32, frames: u32) -> u32 {
    let mut lo = 0u32;
    let mut hi = frames;
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if ffmpeg_ass_time_ms(mid, fps) < target_ms {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    lo
}

fn collect_keyframes(src: &str, fps: u32, frames: u32) -> Option<Vec<u32>> {
    let mut keys = Vec::new();
    keys.push(0);
    keys.push(frames - 1);

    for raw_line in src.trim_start_matches('\u{FEFF}').lines() {
        let line = raw_line.trim_start();
        let Some(rest) = line.strip_prefix("Dialogue:") else {
            continue;
        };

        let mut fields = rest.splitn(10, ',');
        let _layer = fields.next()?;
        let start_str = fields.next()?;
        let end_str = fields.next()?;
        let _style = fields.next()?;
        let _name = fields.next()?;
        let _margin_l = fields.next()?;
        let _margin_r = fields.next()?;
        let _margin_v = fields.next()?;
        let effect = fields.next()?;
        let text = fields.next()?;

        if !effect.trim().is_empty() || has_animation_tags(text) {
            return None;
        }

        let start_ms = parse_ass_time_ms(start_str)?;
        let end_ms = parse_ass_time_ms(end_str)?;
        if end_ms <= start_ms {
            continue;
        }

        let start_frame = first_frame_ge_ms(start_ms, fps, frames);
        if start_frame >= frames {
            continue;
        }
        let end_frame = first_frame_ge_ms(end_ms, fps, frames);
        if end_frame <= start_frame {
            continue;
        }

        keys.push(start_frame);
        if end_frame < frames {
            keys.push(end_frame);
        }
    }

    keys.sort_unstable();
    keys.dedup();
    Some(keys)
}

fn parse_ass_time_ms(s: &str) -> Option<u64> {
    let s = s.trim();
    let mut parts = s.split(':');
    let h_str = parts.next()?;
    let m_str = parts.next()?;
    let sc_str = parts.next()?;
    if parts.next().is_some() {
        return None;
    }

    let (s_str, cs_str) = sc_str.split_once('.')?;
    if h_str.is_empty()
        || m_str.is_empty()
        || s_str.is_empty()
        || cs_str.len() != 2
        || !h_str.bytes().all(|b| b.is_ascii_digit())
        || !m_str.bytes().all(|b| b.is_ascii_digit())
        || !s_str.bytes().all(|b| b.is_ascii_digit())
        || !cs_str.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }

    let h: u64 = h_str.parse().ok()?;
    let m: u64 = m_str.parse().ok()?;
    let sec: u64 = s_str.parse().ok()?;
    let cs: u64 = cs_str.parse().ok()?;
    if m >= 60 || sec >= 60 {
        return None;
    }

    h.checked_mul(3600)?
        .checked_add(m * 60)?
        .checked_add(sec)?
        .checked_mul(1000)?
        .checked_add(cs * 10)
}

fn has_animation_tags(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'{' {
            i += 1;
            continue;
        }
        i += 1;
        while i < bytes.len() && bytes[i] != b'}' {
            if bytes[i] != b'\\' {
                i += 1;
                continue;
            }
            i += 1;
            let start = i;
            while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
                i += 1;
            }
            if start < i && is_animated_tag(&text[start..i]) {
                return true;
            }
        }
        if i < bytes.len() {
            i += 1;
        }
    }
    false
}

fn is_animated_tag(tag: &str) -> bool {
    tag.eq_ignore_ascii_case("move")
        || tag.eq_ignore_ascii_case("fad")
        || tag.eq_ignore_ascii_case("fade")
        || tag.eq_ignore_ascii_case("t")
        || tag.eq_ignore_ascii_case("k")
        || tag.eq_ignore_ascii_case("kf")
        || tag.eq_ignore_ascii_case("ko")
        || tag.eq_ignore_ascii_case("kt")
}

/// 建構平衡二元決策樹形式的 `setpts` 表達式，並壓縮連續影格區段。
fn build_setpts_tree(
    keys: &[u32],
    offset: usize,
    depth: usize,
    out: &mut String,
    max_len: usize,
) -> bool {
    if keys.is_empty() || depth > MAX_TREE_DEPTH || out.len() > max_len {
        return false;
    }

    let len = keys.len();
    if len == 1 {
        let _ = write!(out, "{}", keys[0]);
        return out.len() <= max_len;
    }

    if keys[len - 1] - keys[0] == (len - 1) as u32 {
        let delta = keys[0] - offset as u32;
        if delta == 0 {
            out.push('N');
        } else {
            let _ = write!(out, "N+{delta}");
        }
        return out.len() <= max_len;
    }

    let mid = len / 2;
    let split = offset + mid;
    let _ = write!(out, "if(lt(N,{split}),");
    if !build_setpts_tree(&keys[..mid], offset, depth + 1, out, max_len) {
        return false;
    }
    out.push(',');
    if !build_setpts_tree(&keys[mid..], split, depth + 1, out, max_len) {
        return false;
    }
    out.push(')');
    out.len() <= max_len
}

#[cfg(test)]
mod tests {
    use super::*;

    fn extract_setpts(graph: &str) -> &str {
        let start = graph.find("setpts=").expect("缺少 setpts=") + "setpts=".len();
        let rest = &graph[start..];
        if let Some(quoted) = rest.strip_prefix('\'') {
            let end = quoted.find('\'').expect("setpts 引號未閉合");
            &quoted[..end]
        } else {
            let end = rest.find(',').expect("setpts 後缺少逗號");
            &rest[..end]
        }
    }

    fn eval_expr(expr: &str, n: u32) -> (u32, usize) {
        let mut p = expr;
        let (val, depth) = parse_expr(&mut p, n);
        assert!(p.is_empty(), "殘留表達式: {p}");
        (val, depth)
    }

    fn parse_expr(p: &mut &str, n: u32) -> (u32, usize) {
        if let Some(rest) = p.strip_prefix("if(lt(N,") {
            *p = rest;
            let split = parse_u32(p);
            *p = p.strip_prefix("),").expect("預期 ),");
            let (lv, ld) = parse_expr(p, n);
            *p = p.strip_prefix(',').expect("預期 ,");
            let (rv, rd) = parse_expr(p, n);
            *p = p.strip_prefix(')').expect("預期 )");
            let v = if n < split { lv } else { rv };
            (v, 1 + ld.max(rd))
        } else if let Some(rest) = p.strip_prefix("N+") {
            *p = rest;
            (n + parse_u32(p), 0)
        } else if let Some(rest) = p.strip_prefix('N') {
            *p = rest;
            (n, 0)
        } else {
            (parse_u32(p), 0)
        }
    }

    fn parse_u32(p: &mut &str) -> u32 {
        let len = p.bytes().take_while(|b| b.is_ascii_digit()).count();
        assert!(len > 0, "預期數字: {p}");
        let v = p[..len].parse().unwrap();
        *p = &p[len..];
        v
    }

    #[test]
    fn bubble_multiline_and_graph_format() {
        let ass = "\
[Events]
Dialogue: 0,0:00:00.10,0:00:00.60,Danmu,,0,0,0,,{\\an7\\pos(57,614)}第一行
Dialogue: 0,0:00:00.10,0:00:00.60,Danmu,,0,0,0,,{\\an7\\pos(57,650)}第二行
";
        let g = cached_graph(ass, 1080, 1920, 30, 100).unwrap();
        assert!(g.starts_with(
            "[0:v:0]fps=30:start_time=0:eof_action=pass[base];\
             color=c=black:s=1080x1920:r=30,format=yuv420p,trim=end_frame=4,setpts="
        ));
        assert!(g.contains("crop=1080:1370:0:550"));
        assert!(g.contains("[base][layer]overlay=x=0:y=550:alpha=premultiplied"));
        assert!(g.contains("alphamerge"));
        assert!(g.contains("lut=y=0,ass=captions.ass"));
        assert!(g.contains("lut=y=255,ass=captions.ass"));
        assert!(g.contains("255-y+x"));

        let expr = extract_setpts(&g);
        let expected = [0, 3, 18, 99];
        for (i, &want) in expected.iter().enumerate() {
            let (got, depth) = eval_expr(expr, i as u32);
            assert_eq!(got, want);
            assert!(depth <= 2);
        }
    }

    #[test]
    fn ffmpeg_int_ms_boundaries_and_subframe_skip() {
        let ass = "\
Dialogue: 0,0:00:00.11,0:00:00.12,Danmu,,0,0,0,,{\\an7\\pos(10,10)}過短略過
Dialogue: 0,0:00:00.11,0:00:00.61,Danmu,,0,0,0,,{\\an7\\pos(10,40)}對齊影格
";
        let g = cached_graph(ass, 720, 1280, 30, 30).unwrap();
        assert!(g.contains("trim=end_frame=4,"));
        let expr = extract_setpts(&g);
        let got: Vec<u32> = (0..4).map(|i| eval_expr(expr, i).0).collect();
        assert_eq!(got, vec![0, 4, 19, 29]);

        // fps=49 時，第 49 幀的 FFmpeg double 截斷毫秒為 999 (< 1000)，應於第 50 幀切換。
        let ass_49 = "Dialogue: 0,0:00:01.00,0:00:02.00,Danmu,,0,0,0,,{\\an7\\pos(0,0)}test\n";
        let g49 = cached_graph(ass_49, 640, 360, 49, 120).unwrap();
        let expr49 = extract_setpts(&g49);
        assert_eq!(eval_expr(expr49, 1).0, 50);
    }

    #[test]
    fn rejects_animations_and_invalid_inputs() {
        let cases = [
            "Dialogue: 0,0:00:00.10,0:00:00.60,Danmu,,0,0,0,,{\\move(0,0,10,10)}a",
            "Dialogue: 0,0:00:00.10,0:00:00.60,Danmu,,0,0,0,,{\\fad(100,100)}a",
            "Dialogue: 0,0:00:00.10,0:00:00.60,Danmu,,0,0,0,,{\\t(0,200,\\fs30)}a",
            "Dialogue: 0,0:00:00.10,0:00:00.60,Danmu,,0,0,0,,{\\kf20}a",
            "Dialogue: 0,0:00:00.10,0:00:00.60,Danmu,,0,0,0,Banner;10,a",
            "Dialogue: 0,bad,0:00:00.60,Danmu,,0,0,0,,a",
        ];
        for src in cases {
            assert!(cached_graph(src, 1080, 1920, 30, 100).is_none());
        }
        assert!(cached_graph("", 0, 1920, 30, 100).is_none());
        assert!(cached_graph("", 1080, 1920, 0, 100).is_none());
        assert!(cached_graph("", 1080, 1920, 30, 0).is_none());
    }

    #[test]
    fn balanced_depth_bounds_and_edge_frames() {
        let g1 = cached_graph("", 640, 360, 30, 1).unwrap();
        assert!(g1.contains("trim=end_frame=1,setpts=0,"));

        let mut ass = String::new();
        for i in 0..32u32 {
            let s = i * 2 + 1;
            let e = s + 1;
            let _ = writeln!(
                ass,
                "Dialogue: 0,0:{:02}:{:02}.00,0:{:02}:{:02}.00,Danmu,,0,0,0,,{{\\an7\\pos(10,10)}}m{i}",
                s / 60,
                s % 60,
                e / 60,
                e % 60
            );
        }
        let g = cached_graph(&ass, 1080, 1920, 10, 1000).unwrap();
        let expr = extract_setpts(&g);
        let (_, depth) = eval_expr(expr, 0);
        assert!(depth <= 7);
        assert_eq!(eval_expr(expr, 0).0, 0);
        assert_eq!(eval_expr(expr, 65).0, 999);

        let mut huge = String::new();
        for i in 0..1000u32 {
            let sec = i * 2 + 1;
            let _ = writeln!(
                huge,
                "Dialogue: 0,{}:{:02}:{:02}.00,{}:{:02}:{:02}.50,Danmu,,0,0,0,,x",
                sec / 3600,
                (sec / 60) % 60,
                sec % 60,
                sec / 3600,
                (sec / 60) % 60,
                sec % 60
            );
        }
        assert!(cached_graph(&huge, 1080, 1920, 30, 100_000).is_none());
    }
}
