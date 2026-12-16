pub(super) const MAX_WINDOW: usize = 8 * 1024 * 1024;
const ON_META_PREFIX: &[u8] = b"\x02\x00\x0AonMetaData";
const MIN_SCRIPT_RECORD: usize = 11 + ON_META_PREFIX.len() + 4 + 4;
const MIN_TRACK_TAGS: usize = 3;
const MAX_AMF_DEPTH: usize = 8;
const TAG_AUDIO: u8 = 8;
const TAG_VIDEO: u8 = 9;
const TAG_SCRIPT: u8 = 18;

struct Tag<'a> {
    start: usize,
    tag_type: u8,
    timestamp: u32,
    payload: &'a [u8],
}

enum MediaKind {
    Audio,
    Video { codec: u8, keyframe: bool },
}

/// 檢查 FLV 尾窗是否符合 `[A][timestamp=0 onMetaData][A] EOF` 重複形狀，
/// 若符合則回傳應從檔案末尾移除的位元組數（保留 `onMetaData`）。
pub(super) fn duplicate_suffix(buf: &[u8]) -> Option<usize> {
    let win = if buf.len() > MAX_WINDOW {
        &buf[buf.len() - MAX_WINDOW..]
    } else {
        buf
    };
    let max_a_len = win.len().checked_sub(MIN_SCRIPT_RECORD)? / 2;
    if max_a_len == 0 {
        return None;
    }

    let mut pos = win.len();
    let mut video_count = 0usize;
    let mut audio_count = 0usize;
    let mut video_codec: Option<u8> = None;
    let mut first_video_ts = 0u32;
    let mut last_video_ts = 0u32;
    let mut first_audio_ts = 0u32;
    let mut last_audio_ts = 0u32;
    let mut first_tag_is_keyframe = false;

    let script = loop {
        let tag = prev_tag(win, pos)?;
        if tag.tag_type == TAG_SCRIPT {
            break tag;
        }
        if win.len() - tag.start > max_a_len {
            return None;
        }
        match classify_media(&tag)? {
            MediaKind::Audio => {
                if audio_count == 0 {
                    last_audio_ts = tag.timestamp;
                } else if tag.timestamp >= first_audio_ts {
                    return None;
                }
                first_audio_ts = tag.timestamp;
                audio_count += 1;
                first_tag_is_keyframe = false;
            }
            MediaKind::Video { codec, keyframe } => {
                if *video_codec.get_or_insert(codec) != codec {
                    return None;
                }
                if video_count == 0 {
                    last_video_ts = tag.timestamp;
                } else if tag.timestamp >= first_video_ts {
                    return None;
                }
                first_video_ts = tag.timestamp;
                video_count += 1;
                first_tag_is_keyframe = keyframe;
            }
        }
        pos = tag.start;
    };

    let a2_start = pos;
    let a_len = win.len() - a2_start;
    if a_len == 0
        || !first_tag_is_keyframe
        || video_count < MIN_TRACK_TAGS
        || audio_count < MIN_TRACK_TAGS
        || first_video_ts >= last_video_ts
        || first_audio_ts >= last_audio_ts
        || script.timestamp != 0
        || !is_valid_on_metadata(script.payload)
    {
        return None;
    }

    let a1_start = script.start.checked_sub(a_len)?;
    if win[a1_start..script.start] != win[a2_start..] {
        return None;
    }
    Some(a_len)
}

fn prev_tag(buf: &[u8], end: usize) -> Option<Tag<'_>> {
    if end < 15 {
        return None;
    }
    let p = &buf[end - 4..end];
    let prev_size = usize::try_from(u32::from_be_bytes([p[0], p[1], p[2], p[3]])).ok()?;
    if prev_size < 11 {
        return None;
    }
    let start = end.checked_sub(prev_size.checked_add(4)?)?;
    let hdr = &buf[start..start + 11];
    let tag_type = hdr[0];
    if !matches!(tag_type, TAG_AUDIO | TAG_VIDEO | TAG_SCRIPT) {
        return None;
    }
    let data_size = ((hdr[1] as usize) << 16) | ((hdr[2] as usize) << 8) | (hdr[3] as usize);
    if data_size + 11 != prev_size || hdr[8..11] != [0, 0, 0] {
        return None;
    }
    let timestamp = u32::from_be_bytes([hdr[7], hdr[4], hdr[5], hdr[6]]);
    Some(Tag {
        start,
        tag_type,
        timestamp,
        payload: &buf[start + 11..end - 4],
    })
}

fn classify_media(tag: &Tag<'_>) -> Option<MediaKind> {
    match tag.tag_type {
        TAG_AUDIO => {
            if tag.payload.len() > 2 && (tag.payload[0] >> 4) == 10 && tag.payload[1] == 1 {
                Some(MediaKind::Audio)
            } else {
                None
            }
        }
        TAG_VIDEO => {
            if tag.payload.len() <= 5 {
                return None;
            }
            let frame_type = tag.payload[0] >> 4;
            let codec = tag.payload[0] & 0x0F;
            if !matches!(frame_type, 1 | 2) || !matches!(codec, 7 | 12) || tag.payload[1] != 1 {
                return None;
            }
            Some(MediaKind::Video {
                codec,
                keyframe: frame_type == 1,
            })
        }
        _ => None,
    }
}

fn is_valid_on_metadata(payload: &[u8]) -> bool {
    if !payload.starts_with(ON_META_PREFIX) {
        return false;
    }
    let mut pos = ON_META_PREFIX.len();
    if !matches!(payload.get(pos), Some(0x03 | 0x08)) {
        return false;
    }
    parse_amf0_value(payload, &mut pos, 0) && pos == payload.len()
}

fn skip(data: &[u8], pos: &mut usize, n: usize) -> bool {
    match pos.checked_add(n) {
        Some(next) if next <= data.len() => {
            *pos = next;
            true
        }
        _ => false,
    }
}

fn read_u16(data: &[u8], pos: &mut usize) -> Option<usize> {
    let end = pos.checked_add(2)?;
    let b = data.get(*pos..end)?;
    *pos = end;
    Some(u16::from_be_bytes([b[0], b[1]]) as usize)
}

fn read_u32(data: &[u8], pos: &mut usize) -> Option<usize> {
    let end = pos.checked_add(4)?;
    let b = data.get(*pos..end)?;
    *pos = end;
    usize::try_from(u32::from_be_bytes([b[0], b[1], b[2], b[3]])).ok()
}

fn parse_amf0_object(data: &[u8], pos: &mut usize, depth: usize) -> bool {
    loop {
        let Some(key_len) = read_u16(data, pos) else {
            return false;
        };
        if key_len == 0 {
            return matches!(data.get(*pos), Some(&0x09)) && skip(data, pos, 1);
        }
        if !skip(data, pos, key_len) || !parse_amf0_value(data, pos, depth + 1) {
            return false;
        }
    }
}

fn parse_amf0_value(data: &[u8], pos: &mut usize, depth: usize) -> bool {
    if depth > MAX_AMF_DEPTH {
        return false;
    }
    let Some(&marker) = data.get(*pos) else {
        return false;
    };
    *pos += 1;
    match marker {
        0x00 => skip(data, pos, 8),
        0x01 => skip(data, pos, 1),
        0x02 => read_u16(data, pos).is_some_and(|n| skip(data, pos, n)),
        0x03 => parse_amf0_object(data, pos, depth),
        0x05 | 0x06 => true,
        0x07 => skip(data, pos, 2),
        0x08 => skip(data, pos, 4) && parse_amf0_object(data, pos, depth),
        0x0A => {
            let Some(count) = read_u32(data, pos) else {
                return false;
            };
            if count > data.len() - *pos {
                return false;
            }
            for _ in 0..count {
                if !parse_amf0_value(data, pos, depth + 1) {
                    return false;
                }
            }
            true
        }
        0x0B => skip(data, pos, 10),
        0x0C => read_u32(data, pos).is_some_and(|n| skip(data, pos, n)),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn push_tag(out: &mut Vec<u8>, tag_type: u8, ts: u32, stream_id: [u8; 3], payload: &[u8]) {
        let len = payload.len();
        out.push(tag_type);
        out.push(((len >> 16) & 0xFF) as u8);
        out.push(((len >> 8) & 0xFF) as u8);
        out.push((len & 0xFF) as u8);
        out.push(((ts >> 16) & 0xFF) as u8);
        out.push(((ts >> 8) & 0xFF) as u8);
        out.push((ts & 0xFF) as u8);
        out.push(((ts >> 24) & 0xFF) as u8);
        out.extend_from_slice(&stream_id);
        out.extend_from_slice(payload);
        out.extend_from_slice(&((len + 11) as u32).to_be_bytes());
    }

    fn make_video(codec: u8, keyframe: bool, packet_type: u8, body: &[u8]) -> Vec<u8> {
        let mut p = Vec::with_capacity(5 + body.len());
        p.push((if keyframe { 0x10 } else { 0x20 }) | codec);
        p.push(packet_type);
        p.extend_from_slice(&[0, 0, 0]);
        p.extend_from_slice(body);
        p
    }

    fn make_audio(packet_type: u8, body: &[u8]) -> Vec<u8> {
        let mut p = Vec::with_capacity(2 + body.len());
        p.push(0xAF);
        p.push(packet_type);
        p.extend_from_slice(body);
        p
    }

    fn make_on_metadata(target_len: Option<usize>) -> Vec<u8> {
        let mut p = Vec::new();
        p.extend_from_slice(ON_META_PREFIX);
        p.push(0x08);
        let count: u32 = if target_len.is_some() { 2 } else { 1 };
        p.extend_from_slice(&count.to_be_bytes());
        p.extend_from_slice(&5u16.to_be_bytes());
        p.extend_from_slice(b"width");
        p.push(0x00);
        p.extend_from_slice(&1920.0f64.to_be_bytes());
        if let Some(target) = target_len {
            let pad_len = target - (p.len() + 2 + 3 + 1 + 2 + 3);
            p.extend_from_slice(&3u16.to_be_bytes());
            p.extend_from_slice(b"pad");
            p.push(0x02);
            p.extend_from_slice(&(pad_len as u16).to_be_bytes());
            p.resize(p.len() + pad_len, b'x');
        }
        p.extend_from_slice(&[0x00, 0x00, 0x09]);
        p
    }

    fn build_segment(codec: u8, v_count: usize, a_count: usize, base_ts: u32) -> Vec<u8> {
        let mut seg = Vec::new();
        let (mut vi, mut ai) = (0usize, 0usize);
        while vi < v_count || ai < a_count {
            if vi < v_count {
                let v = make_video(codec, vi == 0, 1, &[0x00, 0x01, (vi & 0xFF) as u8]);
                push_tag(&mut seg, TAG_VIDEO, base_ts + (vi as u32) * 33, [0; 3], &v);
                vi += 1;
            }
            if ai < a_count {
                let a = make_audio(1, &[0xDE, (ai & 0xFF) as u8]);
                push_tag(
                    &mut seg,
                    TAG_AUDIO,
                    base_ts + (ai as u32) * 23 + 5,
                    [0; 3],
                    &a,
                );
                ai += 1;
            }
        }
        seg
    }

    fn build_window(prefix: &[u8], a1: &[u8], script_ts: u32, meta: &[u8], a2: &[u8]) -> Vec<u8> {
        let mut buf = Vec::new();
        buf.extend_from_slice(prefix);
        buf.extend_from_slice(a1);
        push_tag(&mut buf, TAG_SCRIPT, script_ts, [0; 3], meta);
        buf.extend_from_slice(a2);
        buf
    }

    #[test]
    fn observed_shape_93_avc_71_aac_841_metadata() {
        let a = build_segment(7, 93, 71, 120_000);
        let meta = make_on_metadata(Some(841 - 15));
        assert_eq!(meta.len() + 15, 841);
        // 模擬尾窗開頭落在前一個 tag 中段
        let buf = build_window(&[0x55, 0xAA, 0x12, 0x34, 0x99], &a, 0, &meta, &a);
        assert_eq!(duplicate_suffix(&buf), Some(a.len()));
    }

    #[test]
    fn legacy_hevc_and_extended_timestamp_and_amf_object() {
        let a = build_segment(12, 4, 4, 0x00FF_FFF0);
        let mut meta = Vec::new();
        meta.extend_from_slice(ON_META_PREFIX);
        meta.push(0x03);
        meta.extend_from_slice(&9u16.to_be_bytes());
        meta.extend_from_slice(b"keyframes");
        meta.push(0x03);
        meta.extend_from_slice(&5u16.to_be_bytes());
        meta.extend_from_slice(b"times");
        meta.push(0x0A);
        meta.extend_from_slice(&2u32.to_be_bytes());
        meta.push(0x00);
        meta.extend_from_slice(&0.0f64.to_be_bytes());
        meta.push(0x00);
        meta.extend_from_slice(&1.0f64.to_be_bytes());
        meta.extend_from_slice(&[0x00, 0x00, 0x09]);
        meta.extend_from_slice(&8u16.to_be_bytes());
        meta.extend_from_slice(b"hasAudio");
        meta.extend_from_slice(&[0x01, 0x01]);
        meta.extend_from_slice(&5u16.to_be_bytes());
        meta.extend_from_slice(b"empty");
        meta.push(0x05);
        meta.extend_from_slice(&[0x00, 0x00, 0x09]);

        let buf = build_window(&[0x00, 0x00, 0x00, 0x00], &a, 0, &meta, &a);
        assert_eq!(duplicate_suffix(&buf), Some(a.len()));
    }

    #[test]
    fn rejects_missing_or_invalid_script() {
        let a = build_segment(7, 4, 4, 1_000);
        let meta = make_on_metadata(None);

        // 沒有 script，只有時間戳倒退
        let mut no_script = a.clone();
        no_script.extend_from_slice(&a);
        assert_eq!(duplicate_suffix(&no_script), None);

        // script timestamp != 0
        assert_eq!(duplicate_suffix(&build_window(&[], &a, 1, &meta, &a)), None);

        // 非 onMetaData script
        let mut other = b"\x02\x00\x0AonTextData".to_vec();
        other.extend_from_slice(&meta[ON_META_PREFIX.len()..]);
        assert_eq!(
            duplicate_suffix(&build_window(&[], &a, 0, &other, &a)),
            None
        );

        // 截斷的 AMF0 payload
        let bad_amf = &meta[..meta.len() - 1];
        assert_eq!(
            duplicate_suffix(&build_window(&[], &a, 0, bad_amf, &a)),
            None
        );

        // 兩個連續 onMetaData
        let mut two_scripts = a.clone();
        push_tag(&mut two_scripts, TAG_SCRIPT, 0, [0; 3], &meta);
        push_tag(&mut two_scripts, TAG_SCRIPT, 0, [0; 3], &meta);
        two_scripts.extend_from_slice(&a);
        assert_eq!(duplicate_suffix(&two_scripts), None);
    }

    #[test]
    fn rejects_mismatch_trailing_bytes_and_truncation() {
        let a = build_segment(7, 4, 4, 5_000);
        let meta = make_on_metadata(None);
        let base = build_window(&[], &a, 0, &meta, &a);
        assert_eq!(duplicate_suffix(&base), Some(a.len()));

        // payload 差異
        let mut diff_payload = base.clone();
        let idx = diff_payload.len() - 5;
        diff_payload[idx] ^= 0x01;
        assert_eq!(duplicate_suffix(&diff_payload), None);

        // 時間戳差異
        let a_ts = build_segment(7, 4, 4, 5_001);
        assert_eq!(
            duplicate_suffix(&build_window(&[], &a, 0, &meta, &a_ts)),
            None
        );

        // 尾巴多字節
        let mut extra = base.clone();
        extra.push(0x00);
        assert_eq!(duplicate_suffix(&extra), None);

        // 尾端截斷
        assert_eq!(duplicate_suffix(&base[..base.len() - 1]), None);

        // 第一段 A 被尾窗左邊界截斷
        assert_eq!(duplicate_suffix(&base[1..]), None);
    }

    #[test]
    fn rejects_track_keyframe_monotonicity_setup_and_header_violations() {
        let meta = make_on_metadata(None);

        // 只有音訊或包數不足
        for (vc, ac) in [(0, 5), (5, 0), (2, 5), (5, 2)] {
            let a = build_segment(7, vc, ac, 1_000);
            assert_eq!(duplicate_suffix(&build_window(&[], &a, 0, &meta, &a)), None);
        }

        // 首位不是關鍵幀（改為 inter frame）
        let mut non_kf = Vec::new();
        for i in 0..4u32 {
            let v = make_video(7, false, 1, &[1, 2, i as u8]);
            push_tag(&mut non_kf, TAG_VIDEO, 1_000 + i * 33, [0; 3], &v);
            let a = make_audio(1, &[3, i as u8]);
            push_tag(&mut non_kf, TAG_AUDIO, 1_005 + i * 23, [0; 3], &a);
        }
        assert_eq!(
            duplicate_suffix(&build_window(&[], &non_kf, 0, &meta, &non_kf)),
            None
        );

        // 首位是音訊（非關鍵幀開頭）
        let mut audio_first = Vec::new();
        for i in 0..4u32 {
            let a = make_audio(1, &[3, i as u8]);
            push_tag(&mut audio_first, TAG_AUDIO, 1_000 + i * 23, [0; 3], &a);
            let v = make_video(7, i == 0, 1, &[1, 2, i as u8]);
            push_tag(&mut audio_first, TAG_VIDEO, 1_005 + i * 33, [0; 3], &v);
        }
        assert_eq!(
            duplicate_suffix(&build_window(&[], &audio_first, 0, &meta, &audio_first)),
            None
        );

        // 時間戳未嚴格遞增
        let mut flat_ts = Vec::new();
        for i in 0..4u32 {
            let v = make_video(7, i == 0, 1, &[1, 2, i as u8]);
            push_tag(&mut flat_ts, TAG_VIDEO, 1_000 + i * 33, [0; 3], &v);
            let a = make_audio(1, &[3, i as u8]);
            let ats = if i == 2 { 1_028 } else { 1_005 + i * 23 };
            push_tag(&mut flat_ts, TAG_AUDIO, ats, [0; 3], &a);
        }
        assert_eq!(
            duplicate_suffix(&build_window(&[], &flat_ts, 0, &meta, &flat_ts)),
            None
        );

        // 含 AVC setup (packet_type=0) 或 AAC setup (packet_type=0)
        let mut with_setup = build_segment(7, 3, 3, 1_000);
        let seq = make_video(7, true, 0, &[0x01, 0x64, 0x00, 0x1F]);
        push_tag(&mut with_setup, TAG_VIDEO, 1_200, [0; 3], &seq);
        assert_eq!(
            duplicate_suffix(&build_window(&[], &with_setup, 0, &meta, &with_setup)),
            None
        );

        // 混用 AVC 與 HEVC
        let mut mixed = build_segment(7, 3, 3, 1_000);
        let hevc = make_video(12, false, 1, &[0x26, 0x01]);
        push_tag(&mut mixed, TAG_VIDEO, 1_200, [0; 3], &hevc);
        assert_eq!(
            duplicate_suffix(&build_window(&[], &mixed, 0, &meta, &mixed)),
            None
        );

        // StreamID != 0
        let mut bad_sid = build_segment(7, 3, 3, 1_000);
        let v = make_video(7, false, 1, &[9, 9]);
        push_tag(&mut bad_sid, TAG_VIDEO, 1_200, [0, 0, 1], &v);
        assert_eq!(
            duplicate_suffix(&build_window(&[], &bad_sid, 0, &meta, &bad_sid)),
            None
        );
    }

    #[test]
    fn never_panics_on_malformed_or_hostile_amf0() {
        assert_eq!(duplicate_suffix(&[]), None);
        assert_eq!(duplicate_suffix(&[0u8; 64]), None);
        assert_eq!(duplicate_suffix(&[0xFFu8; 64]), None);

        let a = build_segment(7, 3, 3, 1_000);

        // 惡意超大 Strict Array count
        let mut hostile = ON_META_PREFIX.to_vec();
        hostile.extend_from_slice(&[0x03, 0x00, 0x01, b'a', 0x0A, 0xFF, 0xFF, 0xFF, 0xFF]);
        hostile.extend_from_slice(&[0x00, 0x00, 0x09]);
        assert_eq!(
            duplicate_suffix(&build_window(&[], &a, 0, &hostile, &a)),
            None
        );

        // 超深巢狀 AMF0 物件
        let mut deep = ON_META_PREFIX.to_vec();
        for _ in 0..20 {
            deep.extend_from_slice(&[0x03, 0x00, 0x01, b'x']);
        }
        deep.push(0x05);
        for _ in 0..20 {
            deep.extend_from_slice(&[0x00, 0x00, 0x09]);
        }
        assert_eq!(duplicate_suffix(&build_window(&[], &a, 0, &deep, &a)), None);
    }
}
